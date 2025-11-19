use std::io::{BufReader, Seek, SeekFrom, Write};
use std::{env, fs};
use std::fs::File;
use log::{debug};
use mpi::traits::*;
use parse_lib::article_parser::ContentPage;

fn get_file_len(file_path: &str) -> Option<u64> {
    match fs::metadata(file_path) {
        Ok(metadata) => {
            Option::from(metadata.len())
        }
        Err(_) => {
            None
        }
    }
}

fn main() {
    env_logger::init();
    // let path = "../wikipedia_map/data/a.xml";
    let path;
    match env::var("WIKIPEDIA_DUMP_PATH") {
        Ok(val) => {
            path = val;
        }
        Err(_) => {
            panic!("WIKIPEDIA_DUMP_PATH environment variable not set");
        }
    }
    debug!("Using Wikipedia dump path: {}", path);


    let universe = mpi::initialize().unwrap();

    let world = universe.world();

    let rank = world.rank();
    let root_rank = 0;

    debug!("Process {} of {} starting", rank, world.size());

    let mut assigned_range = vec![0u64, 0u64];
    if rank == root_rank {
        debug!("Scattering...");
        let file_len = get_file_len(&path).expect("could not get file length");
        let world_size = world.size();

        let chunk_size = file_len / world_size as u64;
        let chunks: Vec<u64> = (0..world_size).flat_map(|i| {
            vec![i as u64 * chunk_size, (i + 1) as u64 * chunk_size]
        }).collect();

        world.process_at_rank(root_rank).scatter_into_root(&chunks[..], &mut assigned_range[..]);
        debug!("Scattered file ranges to {} processes, each ~{} bytes", world_size, chunk_size);
    } else {
        world.process_at_rank(root_rank).scatter_into(&mut assigned_range[..]);
        debug!("Process {} assigned range {} - {}", rank, assigned_range[0], assigned_range[1]);
    }

    let mut reader = BufReader::new(File::open(path).unwrap());
    // Seek parser to where this one starts
    reader.seek(SeekFrom::Start(assigned_range[0])).expect("Failed to seek to parser start");

    let mut parser = parse_lib::article_parser::ArticleParser::new();

    debug!("Process {} starting parse", rank);
    parser.parse_xml(&mut reader, Option::from(assigned_range[1] - assigned_range[0]), Some(move |progress: u64, total: Option<u64>| {
        debug!("Parser {} of {} / {}", rank, progress, total.unwrap_or(0));
    }));
    debug!("Process {} finished parse: {} content pages, {} redirects", rank, parser.content_pages.len(), parser.redirects.len());
    
    if rank == root_rank {
        let all_content_pages = &mut parser.content_pages;
        let all_redirects = &mut parser.redirects;

        for source_rank in 1..world.size() {
            debug!("Waiting for content pages from process {}", source_rank);

            let mut content_page_count: usize = 0;
            world.process_at_rank(source_rank).receive_into(&mut content_page_count);
            all_content_pages.reserve(content_page_count);
            for _i in 0..content_page_count {
                let mut title_hash: u64 = 0;
                world.process_at_rank(source_rank).receive_into(&mut title_hash);
                
                let title_bytes = world.process_at_rank(source_rank).receive_vec::<u8>();
                let title = String::from_utf8(title_bytes.0).expect("Invalid UTF-8 in title");

                let links = world.process_at_rank(source_rank).receive_vec::<u64>().0;

                all_content_pages.push(ContentPage {
                    title_hash,
                    title,
                    links,
                });
            }

            debug!("Received {} content pages from process {}", content_page_count, source_rank);
            
            let mut redirect_count: usize = 0;
            world.process_at_rank(source_rank).receive_into(&mut redirect_count);
            all_redirects.reserve(redirect_count);
            for _i in 0..redirect_count {
                let mut redir_from: u64 = 0;
                world.process_at_rank(source_rank).receive_into(&mut redir_from);
                let mut redir_to: u64 = 0;
                world.process_at_rank(source_rank).receive_into(&mut redir_to);
                all_redirects.insert(redir_from, redir_to);
            }

            debug!("Received {} redirects from process {}", redirect_count, source_rank);
        }

        debug!("Read {} content pages and {} redirects", all_content_pages.len(), all_redirects.len());

        fs::write("content_pages.data", bincode::serialize(&all_content_pages).unwrap()).expect("Unable to write content pages file");
        fs::write("redirects.data", bincode::serialize(&all_redirects).unwrap()).expect("Unable to write redirects file");
    } else {
        debug!("Process {} sending content pages", rank);
        world.process_at_rank(root_rank).send(&parser.content_pages.len());
        for page in parser.content_pages {
            world.process_at_rank(root_rank).send(&page.title_hash);
            world.process_at_rank(root_rank).send(page.title.as_bytes());

            world.process_at_rank(root_rank).send(page.links.as_slice());
        }

        debug!("Process {} sent content pages", rank);
        
        world.process_at_rank(root_rank).send(&parser.redirects.len());
        for (redir_from, redir_to) in parser.redirects {
            world.process_at_rank(root_rank).send(&redir_from);
            world.process_at_rank(root_rank).send(&redir_to);
        }

        debug!("Process {} sent redirects", rank);
    }

    // to_graph_csv("graph.csv", &content_pages);
}

fn to_graph_csv(csv_file: &str, content_pages: &[parse_lib::article_parser::ContentPage]) {
    let file = std::fs::File::create(csv_file).expect("Unable to create CSV file");
    let mut buf_writer = std::io::BufWriter::new(file);

    buf_writer.write("source,target\n".as_ref()).expect("Unable to write to CSV file");
    for page in content_pages {
        for link in &page.links {
            buf_writer.write(format!("{},{}\n", page.title_hash, link).as_ref()).expect("Unable to write to CSV file");
        }
    }
}

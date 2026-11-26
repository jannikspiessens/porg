use clap::{Parser, error::ErrorKind, CommandFactory};
use url::Url;
use reqwest::blocking::Client;
use scraper::{ElementRef, Html, Selector};
use std::{
    fs::{self, File, create_dir_all},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    io::{self, Write},
    process::{Command, ExitCode},
    time::SystemTime
};

type Error = Box<dyn std::error::Error>;

#[derive(Parser)]
#[command(about, long_about = None)]
struct Args {
    #[arg(
        value_name = "PAPER",
        help = "eprint paper as url or <year>/<number>, defaults to a paper in your downloads"
    )]
    link: Option<String>,

    #[arg(
        value_name = "Filename",
        value_parser = parse_name,
        help = "optional filename for paper"
    )]
    name: Option<String>,

    #[arg(
        short, long,
        help = "Open paper in default pdf reader"
    )]
    open: bool,

    #[arg(
        long,
        value_name = "FILE",
        requires = "link",
        help = "Import this pdf instead of looking in your downloads"
    )]
    pdf: Option<PathBuf>,

    #[arg(
        long,
        help = "Replace the paper in the library with a different version from your downloads"
    )]
    replace: bool,

    #[arg(
        short, long,
        conflicts_with_all = ["link", "name", "pdf", "open"],
        help = "Add all papers in your downloads to the library, without symlinking them"
    )]
    all: bool
}

// A pdf in the downloads directory as saved by the browser: "<year>-<number>.pdf"
struct Download {
    id: String,
    path: PathBuf,
    modified: SystemTime
}

// Papers in ~/.local/share/porg, with an index mapping eprint ids to filenames
struct Library {
    dir: PathBuf,
    index: Vec<(String, String)>
}

const SCHEME: &str = "https://";
const HOST: &str = "eprint.iacr.org";


impl Library {
    fn open(dir: PathBuf) -> io::Result<Self> {
        create_dir_all(dir.join("data"))?;
        let index = match fs::read_to_string(dir.join("index")) {
            Ok(index) => index,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let index = index.lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(id, filename)| (id.to_string(), filename.to_string()))
            .collect();
        Ok(Library { dir, index })
    }

    fn path(&self, filename: &str) -> PathBuf {
        self.dir.join(filename)
    }

    fn filename_of(&self, id: &str) -> Option<&str> {
        self.index.iter().find(|(i, f)| i == id && self.path(f).is_file()).map(|(_, f)| f.as_str())
    }

    // Another paper stored under filename
    fn other_id(&self, id: &str, filename: &str) -> Option<&str> {
        self.index.iter().find(|(i, f)| i != id && f == filename).map(|(i, _)| i.as_str())
    }

    fn add(&mut self, id: &str, filename: &str, data: &str) -> io::Result<()> {
        let data_path = self.dir.join("data").join(filename.trim_end_matches(".pdf"));
        File::create(data_path)?.write_all(data.as_bytes())?;
        self.index.retain(|(i, _)| i != id);
        self.index.push((id.to_string(), filename.to_string()));
        let index = self.index.iter().map(|(i, f)| format!("{i}\t{f}\n")).collect::<String>();
        fs::write(self.dir.join("index"), index)
    }
}

fn parse_name(name: &str) -> Result<String, String> {
    if name.contains('/') { return Err("filename cannot contain '/'".to_string()); }
    Ok(format!("{}.pdf", name.trim_end_matches(".pdf")))
}

// Parse "<year>/<number>" or "<year>-<number>" into "<year>/<number>"
fn split_id(id: &str) -> Option<String> {
    let (year, number) = id.split_once(['/', '-'])?;
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if year.len() != 4 || !digits(year) || !digits(number) { return None; }
    Some(format!("{year}/{number}"))
}

fn parse_paper(link: &str) -> Option<String> {
    let id = match Url::parse(link) {
        Ok(url) if url.host_str() == Some(HOST) => url.path().to_string(),
        Ok(_) => return None,
        Err(_) => link.to_string(),
    };
    split_id(id.trim_matches('/').trim_end_matches(".pdf"))
}

fn parse_download(filename: &str) -> Option<String> {
    let stem = filename.strip_suffix(".pdf")?;
    // browsers name duplicate downloads "<year>-<number> (1).pdf"
    let stem = match stem.rsplit_once(" (") {
        Some((stem, n)) if n.ends_with(')') => stem,
        _ => stem,
    };
    split_id(stem)
}

fn is_pdf(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else { return false };
    let tail = &bytes[bytes.len().saturating_sub(1024)..];
    bytes.starts_with(b"%PDF") && tail.windows(5).any(|w| w == b"%%EOF")
}

fn same_content(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

// eprint papers in dir, newest first
fn find_downloads(dir: &Path) -> Vec<Download> {
    let mut downloads: Vec<Download> = fs::read_dir(dir).into_iter().flatten().flatten()
        .filter_map(|entry| {
            let id = parse_download(&entry.file_name().to_string_lossy())?;
            let modified = entry.metadata().ok()?.modified().ok()?;
            let path = entry.path();
            is_pdf(&path).then_some(Download { id, path, modified })
        }).collect();
    downloads.sort_by(|a, b| b.modified.cmp(&a.modified));
    downloads
}

// Ask which papers in the downloads to use
fn choose_downloads(downloads: &[Download]) -> Result<Vec<String>, Error> {
    let mut papers: Vec<&str> = vec![];
    for d in downloads {
        if !papers.contains(&d.id.as_str()) { papers.push(&d.id); }
    }
    let choice = match papers.len() {
        0 => return Err("no eprint papers found in your downloads".into()),
        1 => vec![papers[0]],
        _ => {
            for (i, id) in papers.iter().enumerate() {
                println!("{}: {id}", i + 1);
            }
            print!("Which paper? (number or 'all') [1] ");
            io::stdout().flush()?;
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            match line.trim() {
                "" => vec![papers[0]],
                "a" | "all" => papers,
                s => {
                    let i = s.parse::<usize>().ok().filter(|i| (1..=papers.len()).contains(i))
                        .ok_or("invalid choice")?;
                    vec![papers[i - 1]]
                },
            }
        },
    };
    Ok(choice.into_iter().map(str::to_string).collect())
}

// Returns the cryptobib filename and the contents of the data file
fn get_metadata(id: &str) -> Result<(String, String), Error> {
    let url = format!("{SCHEME}{HOST}/{id}");
    let text = Client::new().get(&url).send()?.error_for_status()?.text()?;
    let doc = Html::parse_document(&text);

    let meta = |name: &str| Selector::parse(&format!(r#"meta[name="{name}"]"#)).unwrap();
    let content = |e: ElementRef| e.value().attr("content").unwrap_or_default().trim().to_string();
    let names: Vec<String> = doc.select(&meta("citation_author")).map(content).collect();
    let title = doc.select(&meta("citation_title")).next().map(content)
        .ok_or("could not find the title on the ePrint page")?;
    if names.is_empty() { return Err("could not find the authors on the ePrint page".into()); }

    let mut cryptobib = names.iter().map(|n| {
        n.rsplit(' ').next().unwrap()
            .chars().filter(|c| c.is_alphabetic()).collect::<String>()
    }).map(|s| { match names.len() {
        // according to cryptobib format
        1 => {s},
        2..=3 => {s.chars().take(3).collect::<String>()},
        _ => {s.chars().take(1).collect::<String>()},
    }}).collect::<String>();
    cryptobib.push_str(&id[2..4]);
    cryptobib.push_str(".pdf");

    let selector = Selector::parse(r#"p[style="white-space: pre-wrap;"]"#).unwrap();
    let abstr = doc.select(&selector).next()
        .map(|p| p.text().collect::<String>()).unwrap_or_default();

    let names_list = names.iter().fold("".to_string(), |acc, x| format!("{acc}{x}\n"));
    Ok((cryptobib, format!("{title}\n{names_list}{abstr}")))
}

fn move_file(src: &Path, dest: &Path) -> io::Result<()> {
    fs::rename(src, dest).or_else(|_| {
        fs::copy(src, dest)?;
        fs::remove_file(src)
    })
}

// Add paper id to the library from pdf or the downloads, returns its path in the library
fn add_paper(library: &mut Library, id: &str, name: Option<&str>, pdf: Option<&Path>,
             downloads: &[Download], replace: bool) -> Result<PathBuf, Error> {
    let copies: Vec<&Path> = downloads.iter()
        .filter(|d| d.id == id).map(|d| d.path.as_path()).collect();
    // the pdf to import, and whether it is moved (downloads) or copied (--pdf)
    let source = match pdf {
        Some(pdf) => Some((pdf, false)),
        None => copies.first().map(|&path| (path, true)),
    };
    let import = |dest: &Path| -> io::Result<()> {
        let (src, moved) = source.unwrap();
        if moved { move_file(src, dest) } else { fs::copy(src, dest).map(|_| ()) }
    };

    let mut added = false;
    let filename = match library.filename_of(id) {
        Some(filename) => filename.to_string(),
        None => {
            let (cryptobib, data) = get_metadata(id)?;
            let filename = name.map(str::to_string).unwrap_or(cryptobib);
            if let Some(other) = library.other_id(id, &filename) {
                return Err(format!(
                    "{filename} is already used by {other}, choose another filename"
                ).into());
            }
            let path = library.path(&filename);
            // papers from before the index are already in the library
            if !path.is_file() {
                if source.is_none() {
                    return Err(format!(
                        "{}.pdf not found in your downloads, \
                         download {SCHEME}{HOST}/{id}.pdf in your browser first",
                        id.replace('/', "-")
                    ).into());
                }
                import(&path)?;
                added = true;
                println!("added {id} to the library as {filename}");
            }
            library.add(id, &filename, &data)?;
            filename
        }
    };

    let path = library.path(&filename);
    match source {
        _ if added => {},
        Some((src, _)) if src.is_file() && !same_content(src, &path) => {
            if replace {
                import(&path)?;
                println!("replaced {filename} with {}", src.display());
            } else {
                println!(
                    "{} is a different version of {filename}, use --replace to update the library",
                    src.display()
                );
            }
        },
        _ => println!("{id} is in the library as {filename}"),
    }
    // the rest are duplicate downloads of the same paper
    for copy in copies {
        if copy.is_file() && same_content(copy, &path) { fs::remove_file(copy)?; }
    }

    Ok(path)
}

fn run() -> Result<(), Error> {
    let home_dir = dirs::home_dir().ok_or("Unable to find home directory")?;
    let mut library = Library::open(home_dir.join(".local/share/porg"))?;

    let args = Args::parse();
    if let Some(pdf) = &args.pdf {
        if !is_pdf(pdf) { return Err(format!("{} is not a pdf", pdf.display()).into()); }
    }
    let downloads = dirs::download_dir().map(|dir| find_downloads(&dir)).unwrap_or_default();

    if args.all {
        let mut ids: Vec<&str> = downloads.iter().map(|d| d.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        if ids.is_empty() { return Err("no eprint papers found in your downloads".into()); }
        let failed = ids.iter().filter(|&&id| {
            add_paper(&mut library, id, None, None, &downloads, args.replace)
                .inspect_err(|e| eprintln!("porg: {id}: {e}")).is_err()
        }).count();
        if failed > 0 {
            return Err(format!("{failed} of {} papers could not be added", ids.len()).into());
        }
        return Ok(());
    }

    let ids = match &args.link {
        Some(link) => vec![parse_paper(link).unwrap_or_else(|| Args::command().error(
            ErrorKind::ValueValidation,
            format!(r#"<PAPER> must have the form "{SCHEME}{HOST}/<year>/<number>" or "<year>/<number>""#)
        ).exit())],
        None => choose_downloads(&downloads)?,
    };
    if let [id] = &ids[..] {
        return add_and_link(&mut library, id, &args, &downloads);
    }
    let failed = ids.iter().filter(|id| {
        add_and_link(&mut library, id, &args, &downloads)
            .inspect_err(|e| eprintln!("porg: {id}: {e}")).is_err()
    }).count();
    if failed > 0 {
        return Err(format!("{failed} of {} papers could not be added", ids.len()).into());
    }
    Ok(())
}

// Add paper id to the library and symlink it into the current directory
fn add_and_link(library: &mut Library, id: &str, args: &Args, downloads: &[Download])
    -> Result<(), Error> {
    let path = add_paper(library, id, args.name.as_deref(), args.pdf.as_deref(),
                         downloads, args.replace)?;
    let filename = path.file_name().unwrap().to_string_lossy();
    let local_path = Path::new(args.name.as_deref().unwrap_or(&filename));
    match fs::read_link(local_path) {
        Ok(target) if target == path => {},
        _ if local_path.symlink_metadata().is_ok() => {
            println!("{} already exists in this directory, not linking", local_path.display());
        },
        _ => symlink(&path, local_path)?,
    }

    if args.open {
        Command::new("xdg-open").arg(&path).spawn()?;
    }

    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("porg: {e}");
            ExitCode::FAILURE
        }
    }
}

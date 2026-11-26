# Porg

CLI tool for organizing ePrint papers

## Quick install

``` shell
cargo install --git https://github.com/jannikspiessens/porg.git
```

## Usage

``` shell
porg --help
```

ePrint only serves PDFs to browsers, so download the paper in your browser first
(it is saved as `<year>-<number>.pdf`). Then run porg in the directory where you
want the paper:

``` shell
porg
```

Porg picks up the paper from your downloads directory (asking which one if there
are several; answer `all` to take them all), moves it into the library at `~/.local/share/porg` under its
cryptobib name and symlinks it into the current directory. To pick a specific
paper or filename:

``` shell
porg https://eprint.iacr.org/<year>/<number> [filename]
porg <year>/<number> [filename]
```

`porg --all` adds every ePrint paper in your downloads to the library at once
(without symlinking them). A pdf saved elsewhere can be imported with `--pdf <file>`. If the library
already has the paper, porg only creates the symlink; when your downloads hold a
different (newer) version, `--replace` swaps it into the library.

The library keeps an `index` file mapping ePrint ids to filenames, so papers
stored under a custom filename are still found by their id.

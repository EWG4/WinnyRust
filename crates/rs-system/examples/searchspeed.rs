//! How long it takes to find a file by its name, next to what comes with Windows. Everybody looks
//! through the same folder for the same word.
//!
//! `searchspeed <file with our names> <folder> <word>... [only=explorer,index,dir,ours]`
//!
//! - `explorer`: what the search box of a File Explorer window shows, without the window.
//! - `index`: only what the index of Windows knows, which is what the start menu asks.
//! - `dir`: `dir /s /b`.
//! - `ours`: with loading the names and catching up with what has changed, then a second time as
//!   when somebody goes on typing.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

use rs_system::{
    names::{CatchUp, Names},
    search,
};
use windows::{
    Win32::{
        Storage::EnhancedStorage::PKEY_ItemNameDisplay,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree,
            },
            Search::{
                CONDITION_CREATION_DEFAULT, Common::COP_VALUE_CONTAINS, ConditionFactory,
                ICondition, IConditionFactory2,
            },
        },
        UI::Shell::{
            BHID_EnumItems, IEnumShellItems, ISearchFolderItemFactory, IShellItem, IShellItemArray,
            SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem, SIGDN_FILESYSPATH,
            SearchFolderItemFactory,
        },
    },
    core::HSTRING,
};

/// How long until the first one was there, until all were, and how many.
struct Took {
    first: Option<f64>,
    all: f64,
    count: usize,
}

fn explorer(folder: &str, word: &str) -> windows::core::Result<Took> {
    let start = Instant::now();
    let mut took = Took { first: None, all: 0.0, count: 0 };
    // SAFETY: COM is initialized, all strings and interfaces live until the end, and the names
    // are given back.
    unsafe {
        let place: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(folder), None)?;
        let places: IShellItemArray = SHCreateShellItemArrayFromShellItem(&place)?;
        let conditions: IConditionFactory2 =
            CoCreateInstance(&ConditionFactory, None, CLSCTX_INPROC_SERVER)?;
        // The name contains the word, which is what Explorer asks where nothing is indexed.
        let condition: ICondition = conditions.CreateStringLeaf(
            &PKEY_ItemNameDisplay,
            COP_VALUE_CONTAINS,
            &HSTRING::from(word),
            None,
            CONDITION_CREATION_DEFAULT,
        )?;
        let search: ISearchFolderItemFactory =
            CoCreateInstance(&SearchFolderItemFactory, None, CLSCTX_INPROC_SERVER)?;
        search.SetScope(&places)?;
        search.SetCondition(&condition)?;
        let item: IShellItem = search.GetShellItem()?;
        let items: IEnumShellItems = item.BindToHandler(None, &BHID_EnumItems)?;
        let mut one = [None];
        while items.Next(&mut one, None).is_ok()
            && let [Some(found)] = &one
        {
            took.first.get_or_insert_with(|| start.elapsed().as_secs_f64());
            took.count += 1;
            if let Ok(path) = found.GetDisplayName(SIGDN_FILESYSPATH) {
                CoTaskMemFree(Some(path.0.cast()));
            }
            one = [None];
        }
    }
    took.all = start.elapsed().as_secs_f64();
    Ok(took)
}

fn index(folder: &str, word: &str) -> windows::core::Result<Took> {
    let start = Instant::now();
    let count = search::find(word, Some(folder), false, 1000)?.len();
    let all = start.elapsed().as_secs_f64();
    Ok(Took { first: (count > 0).then_some(all), all, count })
}

fn dir(folder: &str, word: &str) -> std::io::Result<Took> {
    let start = Instant::now();
    let pattern = OsString::from(format!("{}\\*{word}*", folder.trim_end_matches('\\')));
    let output = Command::new("cmd").args(["/c", "dir", "/s", "/b", "/a"]).arg(pattern).output()?;
    let count = output.stdout.iter().filter(|byte| **byte == b'\n').count();
    let all = start.elapsed().as_secs_f64();
    Ok(Took { first: None, all, count })
}

fn show(name: &str, took: &Took) {
    let first = took.first.map_or(String::new(), |time| format!("first after {:.4} s, ", time));
    println!("  {name:14} {first}all after {:.4} s, {} found", took.all, took.count);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: COM for this thread, until the program ends.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (options, rest): (Vec<String>, Vec<String>) =
        arguments.into_iter().partition(|text| text.starts_with("only="));
    let [file, folder, words @ ..] = rest.as_slice() else {
        return Err("which file, which folder and which word?".into());
    };
    let wanted = |name: &str| options.iter().all(|text| text.contains(name));
    let (file, below) = (PathBuf::from(file), Path::new(folder));
    for word in words {
        println!("{word} in {folder}");
        if wanted("ours") {
            let start = Instant::now();
            let mut names = Names::load(&file)?;
            names.prepare();
            let find = |names: &Names| {
                let start = Instant::now();
                let count = names.find(&[word], Some(below), 5000, &|| false).len();
                let all = start.elapsed().as_secs_f64();
                Took { first: (count > 0).then_some(all), all, count }
            };
            let mut took = find(&names);
            took.first = took.first.map(|_| start.elapsed().as_secs_f64());
            CatchUp::begin(&mut names).finish(&mut names);
            took.count = find(&names).count;
            took.all = start.elapsed().as_secs_f64();
            show("ours, at first", &took);
            show("ours, then", &find(&names));
        }
        if wanted("index") {
            match index(folder, word) {
                Ok(took) => show("index", &took),
                Err(error) => println!("  index: {}", error.message()),
            }
        }
        if wanted("explorer") {
            show("explorer", &explorer(folder, word)?);
        }
        if wanted("dir") {
            show("dir /s", &dir(folder, word)?);
        }
    }
    Ok(())
}

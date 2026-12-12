use std::{error::Error, path::Path};

use golden_extensions::ExtensionPackage;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let package = match args.as_slice() {
        [command, root] if command == "validate" => {
            let path = Path::new(root);
            if path.is_dir() {
                ExtensionPackage::from_directory(path)?
            } else {
                ExtensionPackage::from_archive(path)?
            }
        }
        [command, root, output] if command == "pack" => {
            let package = ExtensionPackage::from_directory(Path::new(root))?;
            package.write_archive(Path::new(output))?;
            package
        }
        _ => return Err("usage: golden_extension validate <folder-or-package> | pack <folder> <output>".into()),
    };
    let manifest = package.manifest();
    println!("{} {}", manifest.id, manifest.version);
    Ok(())
}

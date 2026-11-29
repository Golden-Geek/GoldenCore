use super::path_for_project;
use std::fs;

#[test]
fn selected_assets_use_relative_paths_only_inside_the_saved_project() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Project");
    let project = root.join("Session.mapgyver");
    let inside = root.join("Assets").join("Start Here.html");
    let outside = temp.path().join("Project Archive").join("Start Here.html");
    for path in [&inside, &outside] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "test").unwrap();
    }
    assert_eq!(path_for_project(&inside, Some(&project)), "Assets/Start Here.html");
    assert_eq!(path_for_project(&outside, Some(&project)), outside.to_str().unwrap());
    assert_eq!(path_for_project(&inside, None), inside.to_str().unwrap());
}

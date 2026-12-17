use nexus_storage::{generation::Generations,durable::Mutation,heap::RecordId,transaction::Record};
use std::{process::Command,path::Path};
#[test]
fn boundary_child(){
 let Ok(path)=std::env::var("NEXUS_BOUNDARY_PATH")else{return;};
 let stage=std::env::var("NEXUS_BOUNDARY_STAGE").unwrap();
 let mut db=Generations::open(Path::new(&path)).unwrap();
 db.commit(vec![Mutation::Put(RecordId(11),Record{key:vec![4],value:vec![5]})]).unwrap();
 db.compact_observed(1,|s|{if s==stage{std::process::exit(73);}}).unwrap();
 panic!("boundary not reached");
}
#[test]
fn publication_boundaries(){
 for stage in ["wal-synced","index-synced","before-publish","marker-synced","marker-renamed","after-publish"]{
 let dir=std::env::temp_dir().join(format!("nexus-boundary-{}-{stage}",std::process::id()));let _=std::fs::remove_dir_all(&dir);
 let status=Command::new(std::env::current_exe().unwrap()).args(["--exact","boundary_child"]).env("NEXUS_BOUNDARY_PATH",&dir).env("NEXUS_BOUNDARY_STAGE",stage).status().unwrap();
 assert_eq!(status.code(),Some(73));
 let mut db=Generations::open(&dir).unwrap();
 assert_eq!(db.generation(),if stage=="after-publish"||stage=="marker-renamed"{1}else{0});
 assert_eq!(db.get(RecordId(11)).unwrap().unwrap().value,vec![5]);
 db.compact().unwrap();drop(db);let db=Generations::open(&dir).unwrap();
 assert_eq!(db.get(RecordId(11)).unwrap().unwrap().value,vec![5]);drop(db);std::fs::remove_dir_all(dir).unwrap();
 }
}

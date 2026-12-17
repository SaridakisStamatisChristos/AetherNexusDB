use nexus_storage::{generation::Generations,durable::Mutation,heap::RecordId,transaction::Record};
use std::{process::Command,path::Path};
#[test]
fn crash_child(){
 let Ok(path)=std::env::var("NEXUS_CRASH_CHILD")else{return;};
 let mut db=Generations::open(Path::new(&path)).unwrap();
 db.commit(vec![Mutation::Put(RecordId(42),Record{key:vec![1],value:vec![9]})]).unwrap();
 if std::env::var_os("NEXUS_CRASH_COMPACT").is_some(){db.compact().unwrap();}
 std::process::abort();
}
#[test]
fn abrupt_exit_releases_lock_and_recovers(){
 for compact in [false,true]{
 let dir=std::env::temp_dir().join(format!("nexus-crash-{}-{compact}",std::process::id()));
 let _=std::fs::remove_dir_all(&dir);
 let mut child=Command::new(std::env::current_exe().unwrap());
 child.args(["--exact","crash_child"]).env("NEXUS_CRASH_CHILD",&dir);
 if compact{child.env("NEXUS_CRASH_COMPACT","1");}
 let status=child.status().unwrap();assert!(!status.success());
 let db=Generations::open(&dir).unwrap();
 assert_eq!(db.get(RecordId(42)).unwrap().unwrap().value,vec![9]);
 assert_eq!(db.generation(),if compact{1}else{0});
 drop(db);std::fs::remove_dir_all(dir).unwrap();
 }
}

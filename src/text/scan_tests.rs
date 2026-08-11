use super::*;

#[test]
fn filter_mes_names_exact() {
    let names = vec!["FIRE_COM.MES", "OPEN_1.MES", "BOSS_01.MES"];
    let filtered = filter_mes_names(&names, "FIRE_COM.MES");
    assert_eq!(filtered, vec!["FIRE_COM.MES"]);
}

#[test]
fn filter_mes_names_glob() {
    let names = vec!["FIRE_COM.MES", "OPEN_1.MES", "OPEN_2.MES", "BOSS_01.MES"];
    let filtered = filter_mes_names(&names, "OPEN*.MES");
    assert_eq!(filtered, vec!["OPEN_1.MES", "OPEN_2.MES"]);
}

#[test]
fn filter_mes_names_multi_pattern() {
    let names = vec!["FIRE_COM.MES", "OPEN_1.MES", "BOSS_01.MES"];
    let filtered = filter_mes_names(&names, "FIRE_COM.MES,BOSS*.MES");
    assert_eq!(filtered, vec!["FIRE_COM.MES", "BOSS_01.MES"]);
}

#[test]
fn filter_mes_names_case_insensitive() {
    let names = vec!["FIRE_COM.MES"];
    let filtered = filter_mes_names(&names, "fire_com.mes");
    assert_eq!(filtered, vec!["FIRE_COM.MES"]);
}

#[test]
fn filter_mes_names_no_match() {
    let names = vec!["FIRE_COM.MES"];
    let filtered = filter_mes_names(&names, "NONEXIST.MES");
    assert!(filtered.is_empty());
}

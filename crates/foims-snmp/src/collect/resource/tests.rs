use super::*;
use async_snmp::Oid;
use crate::vendor::model::Pick;

#[test]
fn pick聚合_max_first() {
    let rows = vec![1.0, 5.0, 3.0];
    let got = aggregate(Pick::Max, rows.clone(), |v| *v);
    assert_eq!(got, vec![5.0]);
    let got = aggregate(Pick::First, rows.clone(), |v| *v);
    assert_eq!(got, vec![1.0]);
}

#[test]
fn index提取() {
    let base = Oid::new([1, 3, 6, 1, 2, 1, 25, 3, 3, 1, 2]);
    let resp = Oid::new([1, 3, 6, 1, 2, 1, 25, 3, 3, 1, 2, 768]);
    assert_eq!(index_after(&resp, &base), Some(vec![768]));
    assert_eq!(index_after(&base, &base), None);
    let composite = Oid::new([1, 3, 6, 1, 4, 1, 2011, 5, 25, 31, 1, 1, 10, 1, 5, 30, 1]);
    let fan_speed = Oid::new([1, 3, 6, 1, 4, 1, 2011, 5, 25, 31, 1, 1, 10, 1, 5]);
    assert_eq!(index_after(&composite, &fan_speed), Some(vec![30, 1]));
}

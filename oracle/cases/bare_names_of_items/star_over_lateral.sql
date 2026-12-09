select * from (select id, v from p) a left join lateral (select a.v as lv, 3 as three where a.v > 10) l on true

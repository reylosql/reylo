select 10 + (select count(*) from nothing group by ()) as n,
       jsonb_build_object('n', (select count(*) from nothing group by ()),
                          'm', (select max(v) from nothing group by ())) as j

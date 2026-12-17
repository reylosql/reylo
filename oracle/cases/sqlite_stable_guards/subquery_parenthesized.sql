select b.v from (select id, case when random() < 0 then id end as v from bb) b where (b.v) is not null and +b.v > 0

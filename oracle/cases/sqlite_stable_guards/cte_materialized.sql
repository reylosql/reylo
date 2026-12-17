with f as materialized (select id, case when random() < 0 then id end as v from bb) select json_group_array(f.v) as doc from f where f.v is not null

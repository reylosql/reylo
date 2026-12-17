with f as (select id, case when random() < 0 then id end as v from bb) select json_group_array(f.v) as doc from f join f f2 on f2.id = f.id where f.v is not null

with s as materialized (select doc -> 'name'::varchar(1) as d from docs) select d -> 0 as a, jsonb_build_object('d', d -> -1) as b from s

select json_build_object('o', (select jsonb_object_agg(k, n)::jsonb from (values ('a', 1)) t (k, n) where n > 5)) as j

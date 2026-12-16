select (select jsonb_build_object('m', (select json_agg(d.id))::text || v.k) from (values ('a')) v (k) group by v.k limit 1) as j from drafts d

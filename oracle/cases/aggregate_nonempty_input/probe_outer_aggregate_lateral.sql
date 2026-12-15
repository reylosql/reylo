select (select jsonb_build_object('m', l.s) from (values ('a')) v (k), lateral (select (select json_agg(d.id))::text || v.k as s) l group by v.k, l.s limit 1) as j from drafts d

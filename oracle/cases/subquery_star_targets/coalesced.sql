select jsonb_build_object('v', coalesce((select s.* from solo s limit 1), 0), 't', coalesce((select s.* from (select min(p.title) from posts p) s), '')) as doc

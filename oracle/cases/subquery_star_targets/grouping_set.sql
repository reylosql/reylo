select jsonb_build_object('v', coalesce((select s.* from solo s limit 1), 0), 'w', (select s.* from solo s limit 1)) as doc from posts p group by rollup (p.title)

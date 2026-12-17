select jsonb_agg(max(p.score)) over () as scores, jsonb_build_object('title', max(p.title), 'n', count(*) + p.id) as o from posts p where p.title <> :title group by (p.id, :title)

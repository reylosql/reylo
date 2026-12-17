select jsonb_agg(coalesce(max(p.score) + p.id, 0)) over () as scores, jsonb_build_object('id', p.id, 'title', coalesce(max(p.title), '')) as o from posts p group by p.id

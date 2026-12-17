select p.id as i, jsonb_agg(max(p.title)) over () as titles, jsonb_build_object('n', count(*)) as o from posts p group by (i, p.user_id)

select jsonb_build_object('running', sum(count(*)) over w) as o, jsonb_agg(max(p.title)) over w as titles from posts p group by p.user_id window w as (order by p.user_id)

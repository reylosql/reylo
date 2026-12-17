select jsonb_agg(max(p.title)) over () as titles, jsonb_agg(count(*)) over (partition by p.user_id) as counts from posts p group by rollup (p.user_id)

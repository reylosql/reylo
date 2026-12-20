select jsonb_agg(max(p.title)) over () as titles, jsonb_agg(count(*)) over () as counts from posts p

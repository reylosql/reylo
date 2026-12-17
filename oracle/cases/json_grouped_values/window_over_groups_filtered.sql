select jsonb_agg(max(p.title)) filter (where p.id > 1) over () as titles, jsonb_agg(count(*) + p.id) over () as counts from posts p group by p.id

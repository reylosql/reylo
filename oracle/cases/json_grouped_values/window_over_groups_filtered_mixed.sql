select jsonb_agg(count(*) + p.id) filter (where p.id > 1) over () as counts, jsonb_agg(max(p.title)) filter (where p.user_id is not null) over () as titles from posts p group by p.id

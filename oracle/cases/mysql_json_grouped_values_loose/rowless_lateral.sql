select (select json_object('n', count(*), 's', (select json_object('k', d.k, 'p', p.id) from posts p, lateral (select x.id as k) d order by p.id limit 1)) from users x where false) as o

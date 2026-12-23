select (select json_object('n', count(*), 's', (with d as (select x.id as k) select json_object('k', d.k) from d limit 1)) from users x where false) as o

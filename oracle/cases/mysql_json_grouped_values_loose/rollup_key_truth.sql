select json_object('k', p.title = 'a', 'l', p.tag like 'x%') as o, count(*) as n from posts p group by p.title = 'a', p.tag like 'x%' with rollup

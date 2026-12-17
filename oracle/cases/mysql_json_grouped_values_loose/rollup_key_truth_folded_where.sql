select (select json_object('k', p.title = 'a') where 1 = 1) as o from posts p group by p.title = 'a' with rollup

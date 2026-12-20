select p.title = 'a' as t, json_object('k', p.title = 'a', 'c', cast(p.title = 'a' as json)) as o from posts p group by t with rollup

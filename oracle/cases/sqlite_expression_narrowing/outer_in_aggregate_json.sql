select (select json_object('x', lower(d.a), 'c', count(*)) from other e where lower(d.a) = 'k') as o from docs d

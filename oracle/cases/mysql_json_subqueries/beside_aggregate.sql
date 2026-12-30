select json_object('n', count(*), 'big', (select x.big from users x order by x.id limit 1)) as o from users u

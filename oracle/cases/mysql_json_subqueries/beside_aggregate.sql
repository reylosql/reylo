select json_object('n', count(*), 'big', (select x.big from users x order by x.id limit 1), 'own', (select x.score from users x where x.id = max(u.id))) as o from users u

select json_object('own', (select x.score from users x where x.id = max(u.id))) as o from users u group by u.kind

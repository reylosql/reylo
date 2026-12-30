select u.id, json_object('n', count(*), 'big', (select x.big from users x where x.id = u.id)) as o from users u group by u.id with rollup

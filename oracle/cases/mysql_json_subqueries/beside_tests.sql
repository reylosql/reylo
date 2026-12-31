select json_object('all', (select x.id from posts x where x.id = u.id), 'exists', exists (select 1 from posts x where x.id = u.id), 'in', u.id in (select x.user_id from posts x)) as o from users u

select id, name from users where id = any(:ids::bigint[]) order by id

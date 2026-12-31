select f.item from (select json_object('kind', 'post') as item from posts union all select json_object('kind', 'user') from users) f

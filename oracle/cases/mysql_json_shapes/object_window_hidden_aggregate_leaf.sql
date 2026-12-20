select (select json_object('m', (select max(u.id)), 'titles', json_arrayagg(any_value(u.title)) over ()) from empty_posts u where u.id = 99) as doc

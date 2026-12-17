select (select json_object('m', (select max(u.id)), 'titles', json_arrayagg(u.title)) from empty_posts u where u.id = 99) as doc

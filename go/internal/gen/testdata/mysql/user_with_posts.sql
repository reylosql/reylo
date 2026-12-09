select u.id, json_object('name', u.name, 'posts', (select json_arrayagg(json_object('id', p.id, 'title', p.title)) from posts p where p.user_id = u.id)) as profile
from users u
where u.id = :id

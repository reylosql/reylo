select (select json_object('title', p.title, 'top', max(u.score)) from posts p group by p.title limit 1) as doc from users u

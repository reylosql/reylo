select jsonb_strip_nulls(jsonb_build_object(
         'name', u.name,
         'bio', u.bio,
         'latest', (select jsonb_build_object('title', p.title, 'score', p.score) from posts p where p.user_id = u.id order by p.id desc limit 1)
       )) as profile
from users u
where u.id = :id

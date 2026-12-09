select u.id,
       json_build_object('name', u.name, 'role', u.role) as profile,
       coalesce((select json_agg(json_build_object('id', p.id, 'title', p.title, 'published_at', p.published_at) order by p.id)
                 from posts p where p.user_id = u.id), '[]') as posts
from users u
where u.email = :email

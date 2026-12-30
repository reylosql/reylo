select
  json_strip_nulls(json_build_object('bio', u.bio, 'name', u.name)) as filled,
  json_build_array(u.id, u.email) as pair,
  (select json_object_agg(p.title, p.status) from posts p where p.user_id = u.id) as titles,
  json_build_object('raw', '\x00ff5c'::bytea, 'share', 5::numeric / 4, 'whole', to_json(u.role)) as odd
from users u
where u.email = :email

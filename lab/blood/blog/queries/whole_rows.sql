select
  (select json_agg(u) from users u where u.email = :email) as everyone,
  (select json_agg(p) from posts p join users u on u.id = p.user_id where u.email = :email) as posts,
  (select json_agg(u) from archive.users u) as archived,
  (select json_agg(o) from (select q as row from (select bio, bio as note from users where email = :email) q) o) as unnamed,
  (select json_agg(c order by c.id) from contacts c) as contacts

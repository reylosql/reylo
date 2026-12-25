select
  u.name,
  u.email,
  (
    select coalesce(jsonb_agg(jsonb_build_object('id', p.id, 'name', p.name) order by p.name), '[]')
    from projects p
    where p."ownerId" = u.id
  ) as projects
from "user" u
where u.id = :id

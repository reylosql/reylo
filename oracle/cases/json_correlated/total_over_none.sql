-- A total returns its row over none, though the WHERE keeps no row where the outer query's column is NULL.
select p.id,
  (select json_build_object('at', p.deleted_at, 'n', count(*)) from comment c where c.created_at = p.deleted_at) as doc,
  (select json_build_object('at', p.deleted_at, 'id', c.id) from comment c where c.created_at = p.deleted_at order by c.id limit 1) as one
from person p

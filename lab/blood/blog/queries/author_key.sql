select u.id, n.author_id,
  (select json_agg(x.note) from archive.notes x where x.author_id = n.author_id) as notes
from archive.notes n join archive.users u on u.id = n.author_id
where n.author_id = :author_id
limit 1

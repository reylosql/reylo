select e.note from events e join (select rowid as id from docs where docs match :q order by rank limit 1) d on d.id = e.id

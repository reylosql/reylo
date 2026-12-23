select a.id, max(b.note) as note from orgs a join members b on b.id = a.id where b.kind = 'x' group by a.id

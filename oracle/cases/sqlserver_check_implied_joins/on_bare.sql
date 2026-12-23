select b.note as one, d.note as two from orgs a join members b on b.id = a.id and kind = 'x' join members d on d.id = b.id + 1 where a.id = 1

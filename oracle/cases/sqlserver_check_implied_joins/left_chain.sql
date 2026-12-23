select b.nick as one, d.nick as two, d.note from orgs a left join members b on b.id = a.id left join members d on d.id = b.id where d.kind = 'x'

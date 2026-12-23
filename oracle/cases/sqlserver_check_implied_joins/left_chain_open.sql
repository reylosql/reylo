select b.nick as one, d.nick as two from orgs a left join members b on b.id = a.id left join members d on d.id = b.id + 1 where a.id = 2

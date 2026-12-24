select b.note from orgs a left join members b on b.id = a.id and b.kind = 'x'

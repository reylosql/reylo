select b.note from orgs a left join (members b join orgs c on c.id = b.id) on a.id = b.id where b.kind = 'x'

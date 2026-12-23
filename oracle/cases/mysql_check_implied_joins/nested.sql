select b.nick from orgs a left join (members b join orgs c on c.id = b.id) on a.id = b.id

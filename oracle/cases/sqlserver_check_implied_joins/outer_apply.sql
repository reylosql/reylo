select b.nick from orgs a outer apply (select top 1 * from members m where m.id = a.id) b

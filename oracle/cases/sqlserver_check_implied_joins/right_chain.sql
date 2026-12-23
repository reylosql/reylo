select b.nick from members b join orgs c on c.id = b.id right join orgs a on a.id = b.id

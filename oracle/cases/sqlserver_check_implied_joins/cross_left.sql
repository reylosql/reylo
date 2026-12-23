select b.nick from orgs a cross join orgs c left join members b on b.id = c.id

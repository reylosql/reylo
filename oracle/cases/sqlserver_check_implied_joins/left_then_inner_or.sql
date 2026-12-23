select b.nick, b.note from orgs a left join members b on b.id = a.id join orgs c on c.id = b.id or c.id = a.id where a.id = 3

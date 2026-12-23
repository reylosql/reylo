select b.nick, b.note from members b left join orgs a on a.id = b.id and b.kind = 'x' where b.id = 2

select b.nick, b.note, a.name from members b left join orgs a on a.id = b.id where b.kind = 'x'

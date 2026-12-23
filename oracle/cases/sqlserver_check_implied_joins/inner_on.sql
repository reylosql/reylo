select b.nick, b.note from orgs a join members b on b.id = a.id and b.kind = 'x'

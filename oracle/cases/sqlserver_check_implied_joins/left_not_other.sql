select b.nick, b.note from orgs a left join members b on b.id = a.id where not (b.kind = 'y' and b.id = 3) and a.id = 3

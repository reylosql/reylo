select b.nick, b.note from orgs a left join members b on b.id = a.id where not (b.id is null) and a.id = 2

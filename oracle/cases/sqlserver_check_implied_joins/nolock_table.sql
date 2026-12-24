select b.nick, b.note from orgs a join members b with (nolock) on b.id = a.id where b.kind = 'x'

select b.nick, b.note from orgs a with (nolock) join members b on b.id = a.id where b.kind = 'x'

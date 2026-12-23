select upper(b.note) as shout, b.nick + N'!' as hey from orgs a join members b on b.id = a.id where b.kind = 'x'

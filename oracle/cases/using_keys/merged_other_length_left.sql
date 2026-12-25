select s.n, t.m from shelves s left join stickers t using (code) where s.code = 'a'

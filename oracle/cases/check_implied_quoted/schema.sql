select b.name from tokens a join other.tokens b on b.id = a.id where b.kind = 'service'

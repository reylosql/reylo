select b.note as one, d.note as two from members b join members d on d.id = b.id - 1 where d.kind = 'x'

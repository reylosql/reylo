select b.id, l.y from teams2 a join (tags2 b join labels l on l.y = x) using (x) where a.id = 1 and b.id = l.tag

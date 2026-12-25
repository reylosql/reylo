select tag, l.tag as l, r.tag as r, 1 as one from left_side l right join right_side r using (tag)

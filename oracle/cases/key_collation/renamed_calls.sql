select u.id from u join (select lower(c), lower(d) from ci_tab where id = 1) t(folded, plain)
on t.folded = u.code

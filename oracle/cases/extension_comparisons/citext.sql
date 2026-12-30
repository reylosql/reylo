select email = 'a@x.com' as e, email <> 'a' as n, email < 'b' as l, email >= nick as g, email = email as s, nick = 'bo' as k, email = name as t, email = 'a'::text as tl, email = $1 as p from people

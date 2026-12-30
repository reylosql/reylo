select email like 'a%' as l, email not ilike 'A%' as i, email ~ '^a' as r, email !~* 'z' as nr, email like name as t, nick like 'b%' as k from people

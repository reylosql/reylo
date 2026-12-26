select id from payments where case when note is null then 'a' else 'b' end = :s

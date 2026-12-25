select role from members where (org, person) = (select fixed, ci from v where id = :id)

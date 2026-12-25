select id from k where ci = (select max(ci) from v where id = :id)

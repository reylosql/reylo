select id from k where raw = (select raw from v where id = :id)

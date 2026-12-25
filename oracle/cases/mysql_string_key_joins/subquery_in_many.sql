select id from k where raw in (select raw from v where note = :note)

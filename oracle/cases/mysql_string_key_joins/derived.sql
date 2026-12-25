select v.id, d.id as k from v join (select id, ci as word from k) d on d.word = v.ci where v.id = :id

select v.id, w.id as k from v join words w on w.word = v.bin where v.id = :id

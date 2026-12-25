select d.id, k.id as k from (select id, raw as bytes from v) d join k on k.raw = d.bytes where d.id = :id

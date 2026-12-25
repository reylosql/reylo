with w as (select id, raw from v where id = :id) select w.id, k.id as k from w join k on k.raw = w.raw

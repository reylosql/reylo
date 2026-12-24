select e.note from events e left join (select shift from settings where id = 1 and random() > 0) s on 1 where e.id = coalesce(length(s.shift), 1)

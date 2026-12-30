insert into copies (id, big) select t.id, t.big from counts t join copies c on c.id = t.id where tiny = :tiny and t.big < :big

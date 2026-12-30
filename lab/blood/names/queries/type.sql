-- every name Blood or its module has
-- "quoted" ${x} \ and */
select id, fn, self, view, "é" as e, "日本" as name, "two words" as words, r, map, seen, sql from "type" where id = :self;

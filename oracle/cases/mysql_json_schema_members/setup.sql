-- A member of a JSON column that a CHECK holds to a JSON Schema, read at a path of plain names
-- (`doc->'$.kind'`, `doc->>'$.kind'`, `json_extract`, `json_unquote(json_extract(…))`), is what
-- the schema holds there. A member that is not there is SQL NULL, and one that is JSON's null is
-- JSON's null, which an unquoting read writes as the text `null`: only a member the schema keeps
-- to a list of strings unquotes to one of them. The column's origin is read from a probe of the
-- column alone, so a WITH query, a derived table or a view of the same name reads nothing.
create table tickets (id int primary key, doc json not null, extra json, check (json_schema_valid('{"type":"object","properties":{"kind":{"enum":["open","closed","pending"]},"customer":{"type":"object","properties":{"plan":{"enum":["pro","free"]},"id":{"type":"integer"},"prefs":{"type":"array","items":{"type":"boolean"}}},"required":["id","plan"],"additionalProperties":false},"cost":{"type":"number"},"visible":{"type":"boolean"},"label":{"type":["string","null"]},"empty":{"type":"null"},"item":{"anyOf":[{"type":"object","properties":{"sku":{"type":"integer"}},"required":["sku"]},{"type":"null"}]},"tags":{"type":"array","items":{"type":"string"}},"maybe":{"enum":["a",null]},"digits":{"enum":["1",1]},"words":{"enum":["it\'s","a\\\\b","café"]}},"required":["kind","customer","visible","empty"],"additionalProperties":false}', doc)));
insert into tickets values (1, '{"kind": "open", "customer": {"plan": "free", "id": 1, "prefs": [true, false]}, "visible": true, "label": null, "empty": null, "cost": 1.25, "item": null, "tags": ["x"], "maybe": null, "digits": 1, "words": "it\'s"}', '{"kind": 4}'), (2, '{"kind": "closed", "customer": {"plan": "pro", "id": -7}, "visible": false, "label": "é", "empty": null, "item": {"sku": 3}, "tags": [], "maybe": "a", "digits": "1", "words": "a\\\\b"}', null), (3, '{"kind": "pending", "customer": {"id": 3, "plan": "free", "prefs": []}, "visible": true, "empty": null}', '[]');
-- Each alternative of a union holds its own members, and a document that is an array, JSON's
-- null or SQL NULL holds none.
create table events (id int primary key, doc json, check (json_schema_valid('{"anyOf":[{"type":"object","properties":{"kind":{"enum":["open"]},"customer":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}},"required":["kind","customer"]},{"type":"object","properties":{"kind":{"enum":["closed"]},"customer":{"type":"object","properties":{"id":{"type":"integer"}}}},"required":["kind"]},{"type":"array","items":{"type":"object"}},{"type":"null"}]}', doc)));
insert into events values (1, '{"kind": "open", "customer": {"id": "abc"}}'), (2, '{"kind": "closed", "customer": {"id": 30}}'), (3, '{"kind": "closed"}'), (4, '[{"kind": "test"}]'), (5, 'null'), (6, null);
-- A table of the same columns with no CHECK, and a view that swaps a checked column for another.
create table plain (id int primary key, doc json, extra json);
insert into plain values (2, '{"kind": 1, "customer": {"id": []}}', '{}'), (8, null, null);
create view swapped as select id, extra as doc, doc as extra from tickets;

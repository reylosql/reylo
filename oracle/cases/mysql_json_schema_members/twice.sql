select json_unquote(doc->>'$.kind') as kind, doc->'$.Kind' as other_case, doc->'$.tags[0]' as tag, doc->'$.*' as every from tickets

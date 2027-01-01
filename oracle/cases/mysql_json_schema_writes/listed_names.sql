select doc, doc -> '$.email' as email, doc -> '$.zip' as zip from listed

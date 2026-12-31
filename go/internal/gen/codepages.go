package gen

import (
	"fmt"
	"strconv"
	"strings"
)

// codePages are the characters past ASCII that each of SQL Server's code pages of one byte has, by the name the type
// descriptor gives it. SQL Server writes any other as a ? or as one that looks like it, and reports nothing.
var codePages = map[string]string{
	"IBM437":       "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u00a0",
	"IBM850":       "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u00ad±‗¾¶§÷¸°¨·¹³²■\u00a0",
	"IBM852":       "ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×čáíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐└┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀ÓßÔŃńňŠšŔÚŕŰýÝţ´\u00ad˝˛ˇ˘§÷¸°¨˙űŘř■\u00a0",
	"IBM866":       "АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмноп░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀рстуфхцчшщъыьэюяЁёЄєЇїЎў°∙·√№¤■\u00a0",
	"windows-874":  "€…‘’“”•–—\u00a0กขฃคฅฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรฤลฦวศษสหฬอฮฯะ\u0e31าำ\u0e34\u0e35\u0e36\u0e37\u0e38\u0e39\u0e3a\u0e3fเแโใไๅๆ\u0e47\u0e48\u0e49\u0e4a\u0e4b\u0e4c\u0e4d\u0e4e\u0e4f\u0e50\u0e51\u0e52\u0e53\u0e54\u0e55\u0e56\u0e57\u0e58\u0e59\u0e5a\u0e5b",
	"windows-1250": "€‚„…†‡‰Š‹ŚŤŽŹ‘’“”•–—™š›śťžź\u00a0ˇ˘Ł¤Ą¦§¨©Ş«¬\u00ad®Ż°±˛ł´µ¶·¸ąş»Ľ˝ľżŔÁÂĂÄĹĆÇČÉĘËĚÍÎĎĐŃŇÓÔŐÖ×ŘŮÚŰÜÝŢßŕáâăäĺćçčéęëěíîďđńňóôőö÷řůúűüýţ˙",
	"windows-1251": "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—™љ›њќћџ\u00a0ЎўЈ¤Ґ¦§Ё©Є«¬\u00ad®Ї°±Ііґµ¶·ё№є»јЅѕїАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюя",
	"windows-1252": "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ\u00a0¡¢£¤¥¦§¨©ª«¬\u00ad®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ",
	"windows-1253": "€‚ƒ„…†‡‰‹‘’“”•–—™›\u00a0΅Ά£¤¥¦§¨©«¬\u00ad®―°±²³΄µ¶·ΈΉΊ»Ό½ΎΏΐΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩΪΫάέήίΰαβγδεζηθικλμνξοπρςστυφχψωϊϋόύώ",
	"windows-1254": "€‚ƒ„…†‡ˆ‰Š‹Œ‘’“”•–—˜™š›œŸ\u00a0¡¢£¤¥¦§¨©ª«¬\u00ad®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏĞÑÒÓÔÕÖ×ØÙÚÛÜİŞßàáâãäåæçèéêëìíîïğñòóôõö÷øùúûüışÿ",
	"windows-1255": "€‚ƒ„…†‡ˆ‰‹‘’“”•–—˜™›\u00a0¡¢£₪¥¦§¨©×«¬\u00ad®¯°±²³´µ¶·¸¹÷»¼½¾¿\u05b0\u05b1\u05b2\u05b3\u05b4\u05b5\u05b6\u05b7\u05b8\u05b9\u05bb\u05bc\u05bd\u05be\u05bf\u05c0\u05c1\u05c2\u05c3װױײ׳״אבגדהוזחטיךכלםמןנסעףפץצקרשת\u200e\u200f",
	"windows-1256": "€پ‚ƒ„…†‡ˆ‰ٹ‹Œچژڈگ‘’“”•–—ک™ڑ›œ\u200c\u200dں\u00a0\u060c¢£¤¥¦§¨©ھ«¬\u00ad®¯°±²³´µ¶·¸¹\u061b»¼½¾\u061fہءآأؤإئابةتثجحخدذرزسشصض×طظعغـفقكàلâمنهوçèéêëىيîï\u064b\u064c\u064d\u064eô\u064f\u0650÷\u0651ù\u0652ûü\u200e\u200fے",
	"windows-1257": "€‚„…†‡‰‹¨ˇ¸‘’“”•–—™›¯˛\u00a0¢£¤¦§Ø©Ŗ«¬\u00ad®Æ°±²³´µ¶·ø¹ŗ»¼½¾æĄĮĀĆÄÅĘĒČÉŹĖĢĶĪĻŠŃŅÓŌÕÖ×ŲŁŚŪÜŻŽßąįāćäåęēčéźėģķīļšńņóōõö÷ųłśūüżž˙",
	"windows-1258": "€‚ƒ„…†‡ˆ‰‹Œ‘’“”•–—˜™›œŸ\u00a0¡¢£¤¥¦§¨©ª«¬\u00ad®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂĂÄÅÆÇÈÉÊË\u0300ÍÎÏĐÑ\u0309ÓÔƠÖ×ØÙÚÛÜƯ\u0303ßàáâăäåæçèéêë\u0301íîïđñ\u0323óôơö÷øùúûüư₫ÿ",
}

// twoBytePages are SQL Server's code pages of two bytes, by the name the type descriptor gives each: the table golang.org/x/text
// has for it, by its package and name, and where SQL Server's own differs from it (reyloTwoByte). go/e2e/pagescheck holds
// each to every character a server's has.
var twoBytePages = map[string]struct{ pkg, table, private, also string }{
	"Windows-31J": {"japanese", "ShiftJIS", "nil", ""},
	"EUC-KR":      {"korean", "EUCKR", "nil", ""},
	"GBK": {"simplifiedchinese", "GBK", `func(pair int) bool {
	return pair >= 0xA6D9 && pair <= 0xA6DF || pair == 0xA6EC || pair == 0xA6ED || pair == 0xA6F3 || pair == 0xA8BC || pair == 0xA8BF || pair >= 0xA989 && pair <= 0xA995 || pair >= 0xFE50
}`, ""},
	"Big5": {"traditionalchinese", "Big5", `func(pair int) bool {
	return pair < 0xA140 || pair >= 0xA3C0 && pair <= 0xA3E0 || pair >= 0xC6A1 && pair <= 0xC8FE || pair >= 0xF9FE
}`, "▓〃倩偽包卄卿婷幵彘撐晴杞沜渝港煮瑜瓩砉"},
}

// pageHelper is the name reylo.go declares a code page's characters by.
func pageHelper(encoding string) string {
	return "reyloPage" + strings.ReplaceAll(encoding, "-", "")
}

func init() {
	for encoding, chars := range codePages {
		name := pageHelper(encoding)
		helpers[name] = helper{src: fmt.Sprintf("// %s are the characters past ASCII of the code page %s.\nconst %[1]s = %[3]s\n", name, encoding, strconv.Quote(chars))}
	}
	for encoding, page := range twoBytePages {
		name := pageHelper(encoding)
		helpers[name] = helper{imports: []string{"golang.org/x/text/encoding/" + page.pkg}, needs: []string{"reyloTwoByte"}, src: fmt.Sprintf("// %s is the code page %s.\nvar %[1]s = reyloTwoByte{%[3]s.%[4]s, %[5]s, %[6]q}\n", name, encoding, page.pkg, page.table, page.private, page.also)}
	}
}

# reader-test of papyrix-reader with the real image converters in place of its stubs, so that
# EPUB pictures are converted and placed on pages, and a page dump that lists them. Reference for
# the pictures on pages of paperust-formats. Configure with -DROOT=<papyrix-reader>.
cmake_minimum_required(VERSION 3.16)
project(paperust_reader_oracle C CXX)
set(CMAKE_CXX_STANDARD 17)

# pngle as the C++ tests pin it (the firmware's pngle 1.0.2).
include(FetchContent)
FetchContent_Declare(pngle
  URL https://codeload.github.com/kikuchan/pngle/tar.gz/745944757fc3f7c75cc65bdd197ef20aa30ad72a
  URL_HASH SHA256=3c0e6c5a4b70b6e207e7aa2a953caeb4d1360179ed6dbab2a295dca6af8e1b37)
FetchContent_Populate(pngle)

set(RT ${ROOT}/tools/reader-test)

# The tool's mocks without the image stubs.
file(COPY ${RT}/mocks/ DESTINATION ${CMAKE_BINARY_DIR}/mocks
  PATTERN "ImageConverter.h" EXCLUDE PATTERN "Bitmap.h" EXCLUDE PATTERN "BitmapHelpers.h" EXCLUDE)
file(COPY ${CMAKE_CURRENT_SOURCE_DIR}/host_extras.h DESTINATION ${CMAKE_BINARY_DIR}/mocks)
foreach(header esp_heap_caps.h freertos/task.h Logging.h)
  file(APPEND ${CMAKE_BINARY_DIR}/mocks/${header} "\n#include <host_extras.h>\n")
endforeach()

# The page dump also lists pictures: "[image WxH at X,Y]".
file(READ ${RT}/main.cpp MAIN)
string(REPLACE
  "        printf(\"\\n\");\n      }\n    }\n  }\n}"
  "        printf(\"\\n\");\n      } else if (elem->getTag() == TAG_PageImage) {\n        auto& ib = static_cast<PageImage*>(elem.get())->getImageBlock();\n        printf(\"[image %ux%u at %d,%d]\\n\", ib.getWidth(), ib.getHeight(), elem->xPos, elem->yPos);\n      }\n    }\n  }\n}"
  MAIN_PATCHED "${MAIN}")
if(MAIN_PATCHED STREQUAL MAIN)
  message(FATAL_ERROR "dumpPages of reader-test changed; update the patch")
endif()
file(WRITE ${CMAKE_BINARY_DIR}/main.cpp "${MAIN_PATCHED}")

add_compile_definitions(TEST_BUILD XML_GE=0 XML_DTD _LARGEFILE64_SOURCE)
find_package(EXPAT REQUIRED)

set(L ${ROOT}/lib)
add_executable(reader-test
  ${CMAKE_BINARY_DIR}/main.cpp
  ${CMAKE_BINARY_DIR}/mocks/platform_stubs.cpp
  ${L}/Txt/src/Txt.cpp ${L}/Markdown/src/Markdown.cpp ${L}/Fb2/src/Fb2.cpp ${L}/Fb2/src/Fb2Parser.cpp
  ${L}/Html/src/Html.cpp ${L}/PageCache/src/HtmlParser.cpp
  ${L}/RenderTypes/src/ParsedText.cpp ${L}/RenderTypes/src/blocks/TextBlock.cpp
  ${L}/RenderTypes/src/blocks/ImageBlock.cpp ${L}/RenderTypes/src/Page.cpp
  ${L}/PageCache/src/PlainTextParser.cpp ${L}/Markdown/src/MarkdownParser.cpp ${L}/Markdown/src/md_parser.c
  ${L}/Epub/src/Epub.cpp ${L}/Epub/src/Epub/BookMetadataCache.cpp
  ${L}/Epub/src/Epub/parsers/ChapterHtmlSlimParser.cpp ${L}/Epub/src/Epub/parsers/ContainerParser.cpp
  ${L}/Epub/src/Epub/parsers/ContentOpfParser.cpp ${L}/Epub/src/Epub/parsers/CoverLinkParser.cpp
  ${L}/Epub/src/Epub/parsers/TocNcxParser.cpp ${L}/Epub/src/Epub/parsers/TocNavParser.cpp
  ${L}/Epub/src/Epub/htmlEntities.cpp ${L}/Epub/src/Epub/css/CssParser.cpp
  ${L}/PageCache/src/EpubChapterParser.cpp ${L}/PageCache/src/PageCache.cpp
  ${L}/EpdFont/src/EpdFont.cpp ${L}/EpdFont/src/EpdFontFamily.cpp ${L}/EpdFont/src/EpdFontLoader.cpp
  ${L}/ExternalFont/src/ExternalFont.cpp
  ${L}/Hyphenation/src/Hyphenation.cpp ${L}/Hyphenation/src/HyphenationCommon.cpp
  ${L}/Hyphenation/src/Hyphenator.cpp ${L}/Hyphenation/src/LanguageRegistry.cpp
  ${L}/Hyphenation/src/LiangHyphenation.cpp
  ${L}/Html5/src/Html5Normalizer.cpp ${L}/ZipFile/src/ZipFile.cpp ${L}/InflateReader/src/InflateReader.cpp
  ${L}/uzlib/src/tinflate.c ${L}/uzlib/src/adler32.c ${L}/uzlib/src/crc32.c
  ${L}/ScriptDetector/src/ScriptDetector.cpp ${L}/Utf8/src/Utf8.cpp ${L}/Utf8/src/Utf8Nfc.cpp
  ${L}/FsHelpers/src/FsHelpers.cpp
  # The image converters.
  ${L}/ImageConverter/src/ImageConverter.cpp
  ${L}/ImageConverter/src/ProgressiveJpegImageConverter.cpp
  ${L}/JpegToBmpConverter/src/JpegToBmpConverter.cpp
  ${L}/picojpeg/src/picojpeg.c
  ${L}/ProgressiveJpeg/src/ProgressiveJpeg.cpp
  ${L}/PngToBmpConverter/src/PngToBmpConverter.cpp
  ${pngle_SOURCE_DIR}/src/pngle.c
  ${pngle_SOURCE_DIR}/src/miniz.c
  ${L}/GfxRenderer/src/Bitmap.cpp
  ${L}/GfxRenderer/src/BitmapHelpers.cpp
)

target_include_directories(reader-test PRIVATE
  ${CMAKE_BINARY_DIR}/mocks
  ${ROOT}/src ${ROOT}/src/core ${ROOT}/src/content
  ${L}/Utf8/src ${L}/Encoding/src ${L}/Serialization/src ${L}/AsyncTask/src ${L}/Memory/src
  ${L}/RenderTypes/src ${L}/Epub/src ${L}/Epub/src/Epub ${L}/Epub/src/Epub/css ${L}/PageCache/src
  ${L}/FsHelpers/src ${L}/ScriptDetector/src ${L}/Markdown/src ${L}/Txt/src ${L}/Fb2/src ${L}/Html/src
  ${L}/GfxRenderer/src ${L}/EpdFont/src ${L}/EpdFont/src/builtinFonts ${L}/ExternalFont/src
  ${L}/ArabicShaper/src ${L}/ThaiShaper/src ${L}/ZipFile/src ${L}/InflateReader/src ${L}/uzlib/src
  ${L}/Hyphenation/src ${L}/Html5/src ${L}/ImageConverter/src ${L}/JpegToBmpConverter/src
  ${L}/PngToBmpConverter/src ${L}/picojpeg/src ${L}/ProgressiveJpeg/src ${pngle_SOURCE_DIR}/src
  ${L}/BoardSupport/include ${L}/BoardSupport/src ${L}/EInkDisplay/include
  ${ROOT}/test/mocks
)
# The converters as on the X4 Pro (progressive JPEG on); the rest of the tool stays as it is built.
set_source_files_properties(
  ${L}/ImageConverter/src/ImageConverter.cpp ${L}/ImageConverter/src/ProgressiveJpegImageConverter.cpp
  ${L}/ProgressiveJpeg/src/ProgressiveJpeg.cpp ${L}/JpegToBmpConverter/src/JpegToBmpConverter.cpp
  ${L}/PngToBmpConverter/src/PngToBmpConverter.cpp
  PROPERTIES COMPILE_DEFINITIONS PAPYRIX_TARGET_X4PRO=1)
# Arduino.h is C++: force it on C++ sources only (picojpeg and pngle are C).
target_compile_options(reader-test PRIVATE $<$<COMPILE_LANGUAGE:CXX>:-include Arduino.h>)
target_link_libraries(reader-test PRIVATE EXPAT::EXPAT)

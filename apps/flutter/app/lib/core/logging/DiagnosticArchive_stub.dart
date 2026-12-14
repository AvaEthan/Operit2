// ignore_for_file: file_names

bool get supportsLocalArchive => false;

Future<({String? path, bool partial})> saveLocalArchive() =>
    throw UnsupportedError('Local Android archives are unavailable');

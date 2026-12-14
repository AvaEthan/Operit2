// ignore_for_file: file_names

import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/services.dart';

import '../host/FileSaveService.dart';
import 'ClientLogger_io.dart' as client;

bool get supportsLocalArchive => Platform.isAndroid;

Future<({String? path, bool partial})> saveLocalArchive() async {
  final flushed = await client.flushForArchive();
  final result = await const MethodChannel('operit/runtime')
      .invokeMapMethod<String, Object?>('exportDiagnosticVolumes');
  if (result == null) throw StateError('Missing diagnostic archive');
  final file = File(result['path']! as String);
  try {
    final name = 'operit-diagnostics-${DateTime.now().millisecondsSinceEpoch}.zip';
    final path = await FileSaveService.saveGeneratedFile(
      generate: () async => XFile(file.path, name: name, mimeType: 'application/zip'),
      name: name,
      acceptedTypeGroups: const [
        XTypeGroup(label: 'ZIP', extensions: ['zip'], mimeTypes: ['application/zip']),
      ],
    );
    return (path: path, partial: !flushed || result['partial'] == true);
  } finally {
    if (await file.exists()) await file.delete();
  }
}
